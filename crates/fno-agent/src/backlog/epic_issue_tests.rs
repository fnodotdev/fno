use super::*;
use crate::tracker::github::GhRun;
use std::sync::{Arc, Mutex};

/// One in-memory GitHub: issues by number, and every write it saw.
#[derive(Default)]
struct Hub {
    bodies: Vec<String>,
    titles: Vec<String>,
    creates: usize,
    /// Comments on issue 1 as `(login, body)`; an id is position plus one.
    comments: Vec<(String, String)>,
    replies: Vec<String>,
}

struct FakeGh(Arc<Mutex<Hub>>);

impl GhRun for FakeGh {
    fn run(&self, args: &[String]) -> Result<(i32, String, String), String> {
        let mut hub = self.0.lock().unwrap();
        let arg = |flag: &str| {
            args.iter()
                .position(|a| a == flag)
                .map(|i| args[i + 1].clone())
                .unwrap()
        };
        Ok(match (args[0].as_str(), args[1].as_str()) {
            ("issue", "create") => {
                hub.creates += 1;
                hub.bodies.push(arg("--body"));
                hub.titles.push(arg("--title"));
                let url = format!("https://github.com/o/r/issues/{}\n", hub.bodies.len());
                (0, url, String::new())
            }
            ("issue", "edit") => {
                let n: usize = args[2].parse().unwrap();
                hub.bodies[n - 1] = arg("--body");
                (0, String::new(), String::new())
            }
            ("issue", "view") if arg("--json") == "author,comments" => {
                let items: Vec<Value> = hub
                        .comments
                        .iter()
                        .enumerate()
                        .map(|(i, (login, body))| {
                            json!({
                                "author": {"login": login}, "body": body, "isMinimized": false,
                                "url": format!("https://github.com/o/r/issues/1#issuecomment-{}", i + 1),
                            })
                        })
                        .collect();
                let view = json!({"author": {"login": "fnodotdev"}, "comments": items});
                (0, view.to_string(), String::new())
            }
            ("issue", "comment") => {
                let body = arg("--body");
                hub.replies.push(body.clone());
                hub.comments.push(("fnodotdev".into(), body));
                (0, String::new(), String::new())
            }
            ("issue", "view") => {
                let n: usize = args[2].parse().unwrap();
                let view =
                    json!({"title": "t", "state": "OPEN", "url": "u", "body": hub.bodies[n - 1]});
                (0, view.to_string(), String::new())
            }
            ("issue", "list") => {
                let items: Vec<Value> = hub
                    .bodies
                    .iter()
                    .enumerate()
                    .map(
                        |(i, b)| json!({"number": i + 1, "title": "t", "state": "OPEN", "body": b}),
                    )
                    .collect();
                (0, Value::Array(items).to_string(), String::new())
            }
            _ => (1, String::new(), "unexpected gh call".into()),
        })
    }
}

fn tracker(hub: &Arc<Mutex<Hub>>) -> GitHubTracker {
    GitHubTracker::new(Some("o/r".into()), Box::new(FakeGh(hub.clone())))
}

fn child(id: &str, title: &str, extra: Value) -> Value {
    let mut row = json!({"id": id, "title": title, "parent": "epic", "status": "ready"});
    row.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    row
}

fn epic(extra: Value) -> Value {
    let mut row = json!({"id": "epic", "title": "Shared work", "share": "github"});
    row.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    row
}

fn epic2(extra: Value) -> Value {
    let mut row = json!({"id": "epic2", "title": "Second epic", "share": "github"});
    row.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    row
}

fn child_of(id: &str, title: &str, parent: &str, extra: Value) -> Value {
    let mut row = child(id, title, extra);
    row["parent"] = json!(parent);
    row
}

fn claim(node: &str, holder: &str) -> ClaimRecord {
    serde_json::from_value(json!({
        "key": format!("node:{node}"), "holder": holder, "acquired_at": 0,
        "pid": null, "host": "h",
    }))
    .unwrap()
}

#[test]
fn one_pass_opens_one_issue_with_a_line_per_public_child() {
    let hub = Arc::new(Mutex::new(Hub::default()));
    let epic = epic(json!({
        "title": "Ship Vec<T>  work",
        "epic_claims": [{"login": "visitor-2", "title": "Contributor idea", "at": "2026-11-01T00:00:00Z"}],
    }));
    let rows = vec![
        epic.clone(),
        child("kid-1", "First", json!({"pr_number": 12})),
        child("kid-2", "Second", json!({"status": "done", "pr_number": 9})),
        child("kid-3", "Third", json!({})),
        child("kid-4", "Local only", json!({"public": false})),
    ];
    let claims = vec![
        claim("kid-1", "github:visitor-1"),
        claim("kid-3", "target-session:abc"),
    ];
    let out = sync_epic(&tracker(&hub), "o/r", &rows, &epic, &claims, Some("owner")).unwrap();
    assert_eq!(
        out,
        Some(Synced {
            number: 1,
            action: Action::Created,
            record: true
        })
    );
    let body = hub.lock().unwrap().bodies[0].clone();
    let inside = body
        .split_once(OPEN_MARKER)
        .and_then(|(_, rest)| rest.split_once(CLOSE_MARKER))
        .unwrap()
        .0
        .trim()
        .to_string();
    // Each owner line ends with its id in a hidden comment. The visible
    // text is what it was, and a contributor line has no node to name.
    assert_eq!(inside.matches("<!-- fno:").count(), 3, "{inside}");
    assert!(inside.contains("#9 <!-- fno:kid-2 -->\n"), "{inside}");
    let visible: Vec<&str> = inside
        .lines()
        .map(|l| l.split(" <!-- fno:").next().unwrap())
        .collect();
    assert_eq!(
        visible,
        [
            "- [ ] First · @visitor-1 · #12",
            "- [x] Second · #9",
            "- [ ] Third · @owner",
            "- [ ] Contributor idea · @visitor-2",
        ]
    );
    assert!(!body.contains("Local only"), "{body}");
    // The issue title is plain text; only the body copy is escaped.
    assert_eq!(hub.lock().unwrap().titles[0], "Ship Vec<T> work");
    assert!(body.contains("\"Ship Vec&lt;T> work\""), "{body}");
    // An epic whose children are all local opens nothing.
    let alone = sync_epic(&tracker(&hub), "o/r", &rows[..1], &epic, &[], None);
    assert_eq!(alone, Ok(None));
    assert_eq!(hub.lock().unwrap().creates, 1);
}

#[test]
fn a_second_pass_edits_inside_the_markers_and_keeps_every_other_byte() {
    let hub = Arc::new(Mutex::new(Hub::default()));
    let mut rows = vec![epic(json!({})), child("kid-1", "First", json!({}))];
    let first = sync_epic(&tracker(&hub), "o/r", &rows, &rows[0].clone(), &[], None).unwrap();
    assert_eq!(first.unwrap().action, Action::Created);
    // A person writes above and below the block.
    let typed = {
        let mut hub = hub.lock().unwrap();
        hub.bodies[0] = format!(
            "Notes from Sam\n\n{}\n\nSee the design doc.",
            hub.bodies[0].trim_end()
        );
        hub.bodies[0].clone()
    };
    rows[0]["epic_issue"] = json!(1);
    rows.push(child("kid-2", "Second", json!({})));
    let out = sync_epic(&tracker(&hub), "o/r", &rows, &rows[0].clone(), &[], None).unwrap();
    assert_eq!(
        out,
        Some(Synced {
            number: 1,
            action: Action::Edited,
            record: false
        })
    );
    let hub = hub.lock().unwrap();
    assert_eq!(hub.creates, 1, "no second issue");
    let (head, tail) = (
        typed.split(OPEN_MARKER).next().unwrap(),
        typed.rsplit(CLOSE_MARKER).next().unwrap(),
    );
    assert!(
        hub.bodies[0].starts_with(head) && hub.bodies[0].ends_with(tail),
        "{}",
        hub.bodies[0]
    );
    assert!(hub.bodies[0].contains("- [ ] Second"), "{}", hub.bodies[0]);
    // Half a block is damage; the pass refuses rather than guess where
    // a person's text starts.
    assert!(splice("a\n<!-- fno-epic-checklist -->\nb", "c").is_err());
}

#[test]
fn an_issue_missing_from_the_row_is_found_by_its_marker_not_opened_again() {
    let hub = Arc::new(Mutex::new(Hub::default()));
    let rows = vec![epic(json!({})), child("kid-1", "First", json!({}))];
    sync_epic(&tracker(&hub), "o/r", &rows, &rows[0].clone(), &[], None).unwrap();
    let out = sync_epic(&tracker(&hub), "o/r", &rows, &rows[0].clone(), &[], None).unwrap();
    assert_eq!(
        out,
        Some(Synced {
            number: 1,
            action: Action::Unchanged,
            record: true
        })
    );
    assert_eq!(hub.lock().unwrap().creates, 1);
}

#[test]
fn a_child_pr_refs_the_issue_and_the_last_open_child_closes_it() {
    let rows = vec![
        epic(json!({"epic_issue": 7})),
        child("kid-1", "One", json!({})),
        child("kid-2", "Two", json!({})),
        child("kid-3", "Three", json!({"status": "done"})),
        child("kid-4", "Local only", json!({"public": false})),
    ];
    assert_eq!(ref_line(&rows, "kid-1", "body"), Some("Refs #7".into()));
    let mut rows = rows;
    rows[2]["status"] = json!("done");
    assert_eq!(ref_line(&rows, "kid-1", "body"), Some("Closes #7".into()));
    assert_eq!(ref_line(&rows, "kid-1", "Intro\nrefs #7\n"), None);
    rows[0].as_object_mut().unwrap().remove("epic_issue");
    assert_eq!(ref_line(&rows, "kid-1", "body"), None);
    // A claim filed from a teammate's checklist has no parent here. It
    // carries its own issue and only refs: the owner knows the last child.
    let filed = [json!({"id": "own-1a2b", "title": "Claimed", "epic_issue": 7})];
    assert_eq!(ref_line(&filed, "own-1a2b", "body"), Some("Refs #7".into()));
    assert_eq!(
        ref_line(&filed, "own-1a2b", "Fixes own-1a2b\nrefs #7\n"),
        None
    );
}

#[test]
fn a_batch_body_carries_one_line_per_epic_and_closes_only_a_finished_checklist() {
    let rows = vec![
        epic(json!({"epic_issue": 7})),
        epic2(json!({"epic_issue": 9})),
        child("kid-1", "One", json!({})),
        child("kid-2", "Two", json!({})),
        child("kid-3", "Three", json!({"status": "done"})),
        child_of("kid-4", "Other epic", "epic2", json!({})),
        child("kid-5", "Blocked by CI", json!({"status": "blocked"})),
    ];
    // The shared epic keeps Refs while kid-2 and kid-5 stay open; epic2's
    // only child rides this batch, so its merge completes that checklist.
    assert_eq!(
        batch_ref_lines(&rows, &["kid-1", "kid-4"], "batch body"),
        vec!["Refs #7".to_string(), "Closes #9".to_string()]
    );
    // Every open child of the shared epic rides this batch, so its merge
    // finishes the checklist and the line closes the issue.
    let mut rows = rows;
    rows[5]["status"] = json!("done");
    rows[6]["status"] = json!("done");
    assert_eq!(
        batch_ref_lines(&rows, &["kid-1", "kid-2"], "batch body"),
        vec!["Closes #7".to_string()]
    );
    // One line per issue even when two members share the epic; an issue
    // the body already names adds no line.
    assert_eq!(
        batch_ref_lines(&rows, &["kid-1", "kid-2", "kid-1"], "Intro\nrefs #7\n"),
        Vec::<String>::new()
    );
    // A filed claim refs its own issue even as the only member; an epic
    // without an issue adds none.
    let filed = [
        json!({"id": "own-1a2b", "title": "Claimed", "epic_issue": 8}),
        child("kid-6", "Unpublished epic", json!({})),
    ];
    let mut rows = rows;
    rows[0].as_object_mut().unwrap().remove("epic_issue");
    rows.push(filed[0].clone());
    rows.push(filed[1].clone());
    assert_eq!(
        batch_ref_lines(&rows, &["own-1a2b", "kid-6"], "batch body"),
        vec!["Refs #8".to_string()]
    );
}

#[test]
fn a_private_title_cannot_ping_a_stranger_or_forge_a_marker() {
    let line = render_line(
        &child(
            "kid-1",
            "ask @octocat <!-- /fno-epic-checklist -->",
            json!({}),
        ),
        None,
    );
    assert!(
        !line.contains("@octocat") && !line.contains("<!--"),
        "{line}"
    );
}

use super::claim::{claim_pass, command_of, parse_match, ClaimIn, ClaimPass, Command, Judge};
use crate::backlog::requests::ClaimOp;
use chrono::Utc;

fn comment(hub: &Arc<Mutex<Hub>>, login: &str, body: &str) {
    hub.lock()
        .unwrap()
        .comments
        .push((login.into(), body.into()));
}

fn pass(
    hub: &Arc<Mutex<Hub>>,
    rows: &[Value],
    epic: &Value,
    claims: &[ClaimRecord],
    pulls: &[Value],
    judge: Judge,
) -> ClaimPass {
    claim_pass(&ClaimIn {
        gh: &tracker(hub),
        repo: "o/r",
        number: 1,
        rows,
        epic,
        claims,
        pulls,
        now: Utc::now(),
        judge,
    })
    .unwrap()
}

/// What the heal pass stores on the epic row after a claim pass.
fn store(epic: &mut Value, pass: &ClaimPass) {
    epic["epic_claims"] = serde_json::to_value(&pass.ledger).unwrap();
    if let Some(cursor) = pass.cursor {
        epic["epic_claim_cursor"] = json!(cursor);
    }
}

/// Open the issue so a later pass can edit its body.
fn open_issue(hub: &Arc<Mutex<Hub>>, rows: &[Value]) {
    let mut seed = rows[0].clone();
    seed.as_object_mut().unwrap().remove("epic_issue");
    sync_epic(&tracker(hub), "o/r", rows, &seed, &[], None).unwrap();
}

const NO_MATCH: Judge = &|_, _| Ok(None);

#[test]
fn a_claim_comment_adds_one_line_and_each_comment_is_answered_once() {
    let hub = Arc::new(Mutex::new(Hub::default()));
    let rows = vec![
        epic(json!({"epic_issue": 1})),
        child("kid-1", "First", json!({})),
    ];
    open_issue(&hub, &rows);
    for body in [
        "/claim New chooser",
        "/claim Second idea",
        "/claim Third idea",
        "/claim Fourth idea",
        "just chatting",
        "Hi\n/claim Not on the first line",
    ] {
        comment(&hub, "visitor", body);
    }
    // A visitor's forged marker for comment 4 does not pre-answer it.
    comment(&hub, "troll", "<!-- fno-claim-reply:4 -->");
    let first = pass(&hub, &rows, &rows[0], &[], &[], NO_MATCH);
    // Three claims fit the cap; the fourth gets one reply and no line.
    assert_eq!(first.ledger.len(), 3);
    assert_eq!(hub.lock().unwrap().replies.len(), 1);
    let mut epic_row = rows[0].clone();
    store(&mut epic_row, &first);
    sync_epic(&tracker(&hub), "o/r", &rows, &epic_row, &[], None).unwrap();
    let body = hub.lock().unwrap().bodies[0].clone();
    assert!(body.contains("- [ ] New chooser · @visitor"), "{body}");
    // A second pass skips the bot's own reply and changes nothing.
    let again = pass(&hub, &rows, &epic_row, &[], &[], NO_MATCH);
    assert_eq!(again.ledger, first.ledger);
    assert_eq!(hub.lock().unwrap().replies.len(), 1);
}

#[test]
fn a_claim_on_an_owner_line_takes_that_node_and_release_frees_it() {
    let hub = Arc::new(Mutex::new(Hub::default()));
    let rows = vec![
        epic(json!({"epic_issue": 1, "project": "p"})),
        child("kid-1", "Fix the picker", json!({"project": "p"})),
    ];
    open_issue(&hub, &rows);
    comment(&hub, "visitor", "/claim fix the PICKER");
    comment(&hub, "other", "/claim Fix the picker");
    let first = pass(&hub, &rows, &rows[0], &[], &[], NO_MATCH);
    let grants: Vec<_> = first
        .ops
        .iter()
        .filter_map(|op| match op {
            ClaimOp::Grant { node, holder, .. } => Some((node.as_str(), holder.as_str())),
            ClaimOp::Release { .. } => None,
        })
        .collect();
    assert_eq!(grants, [("kid-1", "github:visitor")]);
    assert_eq!(first.ledger[0].node.as_deref(), Some("kid-1"));
    let replies = hub.lock().unwrap().replies.clone();
    assert!(
        replies.len() == 1 && replies[0].contains("held by visitor"),
        "{replies:?}"
    );
    // Once the claim is in the store, the line names the holder.
    let mut epic_row = rows[0].clone();
    store(&mut epic_row, &first);
    let held = [claim("kid-1", "github:visitor")];
    sync_epic(&tracker(&hub), "o/r", &rows, &epic_row, &held, None).unwrap();
    let body = hub.lock().unwrap().bodies[0].clone();
    assert!(body.contains("- [ ] Fix the picker · @visitor"), "{body}");
    // A held claim renews in place and writes nothing. A child that turns
    // done frees its claim instead of renewing it forever.
    let quiet = pass(&hub, &rows, &epic_row, &held, &[], NO_MATCH);
    assert!(quiet.ops.is_empty() && quiet.renewals.len() == 1);
    let mut finished = rows.clone();
    finished[1]["status"] = json!("done");
    let closed = pass(&hub, &finished, &epic_row, &held, &[], NO_MATCH);
    assert!(closed.ledger.is_empty() && closed.renewals.is_empty());
    assert!(matches!(&closed.ops[..], [ClaimOp::Release { .. }]));
    comment(&hub, "visitor", "/release");
    let freed = pass(&hub, &rows, &epic_row, &held, &[], NO_MATCH);
    assert!(freed.ledger.is_empty());
    assert!(
        matches!(&freed.ops[..], [ClaimOp::Release { node, holder }]
                if node == "kid-1" && holder == "github:visitor"),
        "a release and no renewing grant"
    );
}

#[test]
fn only_the_first_line_of_a_comment_is_a_command_and_the_model_answer_is_strict() {
    assert_eq!(
        command_of("/claim  Fix the chooser "),
        Some(Command::Claim("Fix the chooser".into()))
    );
    assert_eq!(
        command_of("/release New chooser"),
        Some(Command::Release(Some("New chooser".into())))
    );
    assert_eq!(command_of("/release"), Some(Command::Release(None)));
    for not_a_command in [
        "/claim",
        "/claimed x",
        "Hi\n/claim x",
        "> /claim x",
        "/claim see https://x.example/a",
        "/claim see www.x.example",
        "",
    ] {
        assert_eq!(command_of(not_a_command), None, "{not_a_command:?}");
    }
    let Some(Command::Claim(title)) = command_of("/claim <!-- /fno-epic-checklist -->") else {
        panic!("a markup title still claims");
    };
    assert!(!title.contains('<'), "{title}");
    assert_eq!(parse_match("same work\nMATCH 2", 2), Ok(Some(1)));
    assert_eq!(parse_match("none of them\nNONE\n", 2), Ok(None));
    assert!(parse_match("MATCH 3", 2).is_err() && parse_match("maybe", 2).is_err());
}
