use super::*;
use crate::state::RegistryEntry;

fn entry(name: &str, node: Option<&str>) -> RegistryEntry {
    RegistryEntry {
        name: name.to_string(),
        node: node.map(str::to_string),
        ..Default::default()
    }
}

fn graph(statuses: &[(&str, &str)]) -> GraphRead {
    GraphRead {
        statuses: statuses
            .iter()
            .map(|(id, s)| (id.to_string(), s.to_string()))
            .collect(),
        ..Default::default()
    }
}

// AC1-HP: the name route resolves what the reverse join missed.
#[test]
fn route_rows() {
    let g = graph(&[("x-dddd", "done")]);
    let e = entry("target-x-dddd-gc-sweep-reap-guard-checks-ide", None);
    let route = resolve(&e, "01a078c3-not-anywhere", &g, None);
    assert_eq!(route.node.as_deref(), Some("x-dddd"));
    assert_eq!(route.source, Some(NodeSource::Name));

    let g = graph(&[("x-aaaa", "done"), ("x-bbbb", "done")]);
    let e = entry("target-x-aaaa-row", Some("x-aaaa"));
    let route = resolve(&e, "", &g, None);
    assert_eq!(route.node.as_deref(), Some("x-aaaa"));
    assert_eq!(route.source, Some(NodeSource::Registry));
    assert_eq!(route.agreeing, vec![NodeSource::Name]);

    let mut g = graph(&[("x-aaaa", "done")]);
    g.index.insert(
        "sid-1".to_string(),
        vec![("x-aaaa".to_string(), "done".to_string())],
    );
    let e = entry("target-x-aaaa-row", Some("x-aaaa"));
    let route = resolve(&e, "SID-1", &g, None);
    assert_eq!(route.source, Some(NodeSource::Sessions));
    assert_eq!(route.agreeing, vec![NodeSource::Registry, NodeSource::Name]);

    let g = graph(&[("x-aaaa", "done"), ("x-bbbb", "done")]);
    // the registry field is the conflicting witness
    let e = entry("target-x-aaaa-row", Some("x-bbbb"));
    let route = resolve(&e, "sid-none", &g, None);
    assert_eq!(route.node.as_deref(), Some("x-bbbb"));
    assert_eq!(route.source, Some(NodeSource::Registry));
    assert_eq!(
        route.conflict,
        Some((NodeSource::Name, "x-aaaa".to_string()))
    );
    assert!(route.agreeing.is_empty());

    let mut g = graph(&[("x-aaaa", "done"), ("x-bbbb", "done")]);
    g.index.insert(
        "sid-set".to_string(),
        vec![
            ("x-aaaa".to_string(), "done".to_string()),
            ("x-bbbb".to_string(), "done".to_string()),
        ],
    );
    let e = entry("unidentified-row", Some("x-bbbb"));
    let route = resolve(&e, "sid-set", &g, None);
    assert_eq!(route.node.as_deref(), Some("x-aaaa"));
    assert_eq!(route.source, Some(NodeSource::Sessions));
    assert_eq!(route.agreeing, vec![NodeSource::Registry]);
    assert_eq!(route.conflict, None);

    let mut g = graph(&[("x-aaaa", "done"), ("x-cccc", "done")]);
    g.index.insert(
        "sid-conflict".to_string(),
        vec![("x-aaaa".to_string(), "done".to_string())],
    );
    let mut e = entry("unidentified-row", Some("x-cccc"));
    e.harness_session_id = Some("sid-conflict".into());
    let route = resolve(&e, "sid-conflict", &g, None);
    assert_eq!(route.node.as_deref(), Some("x-aaaa"));
    assert_eq!(route.source, Some(NodeSource::Sessions));
    assert_eq!(
        route.conflict,
        Some((NodeSource::Registry, "x-cccc".to_string()))
    );
    assert!(route.agreeing.is_empty());

    // A name that answers the parent epic of a sessions node agrees.
    let mut g = graph(&[("x-07d6", "done"), ("x-d31f", "ready")]);
    g.index.insert(
        "sid-epic".to_string(),
        vec![("x-07d6".to_string(), "done".to_string())],
    );
    g.parents.insert("x-07d6".to_string(), "x-d31f".to_string());
    let route = resolve(&entry("t-epic-x-d31f", None), "sid-epic", &g, None);
    assert_eq!(route.node.as_deref(), Some("x-07d6"));
    assert_eq!(route.agreeing, vec![NodeSource::Name]);
    assert_eq!(route.conflict, None);

    let g = graph(&[("x-ffff", "done"), ("y-ffff", "done")]);
    let e = entry("target-ffff-row", None);
    let route = resolve(&e, "sid-none", &g, None);
    assert_eq!(route.node, None);
    assert_eq!(route.source, None);
    assert_eq!(route.work_state(&g.statuses), WorkState::NoProvenance);

    let g = graph(&[("x-0000", "done"), ("x-ffff", "done")]);
    let e = entry("t-x-0000-feed-timeout", None);
    let route = resolve(&e, "sid-none", &g, None);
    assert_eq!(route.node.as_deref(), Some("x-0000"));
    assert_eq!(route.source, Some(NodeSource::Name));
}

// The registry field outranks the name (rule, ported).

// The sessions join outranks everything; later sources corroborate.

// AC3-HP: a later source naming the SAME node corroborates.

// AC1-HP: a strong dispatch record owns the verdict; a conflicting
// transcript mention cannot veto it.

// AC4-EDGE: two STRONG-tier witnesses that disagree are not evidence.

// AC1-HP: a session dispatched under several nodes carries one
// sessions[] row per node, so a later strong source answering ANY of
// them agrees with the witness. Only an answer outside the set is a
// conflict, and `route.node` stays the first row so the work verdict
// does not move.

// AC1-EDGE: an answer outside the set is still a conflict.

// AC8-EDGE: a bare hex matching two ids is ambiguous and answers
// nothing; the cascade falls through.

// A hex-looking slug word in a later position is never read as an id
// (rule, ported).

// AC2-HP: the blueprint wrapper shape resolves too, so the fix is not
// shaped to one wrapper.

// AC3-EDGE: the unwrapped path that already worked still resolves.

// AC4-EDGE: a wrapped row encoding no node answers nothing. The window
// rule, not a blanket match, keeps `feed` inert behind `lane`.

// The pair arm keeps answering the census shapes it answered before
// the scan replaced the hard index.

// AC7-EDGE shape: no source resolves, nothing is invented.
#[test]
fn verdict_rows() {
    let g = graph(&[("x-aaaa", "done")]);
    let e = entry("codex-turnend-probe", None);
    let route = resolve(&e, "sid-none", &g, None);
    assert_eq!(route, NodeRoute::default());
    assert_eq!(route.work_state(&g.statuses), WorkState::NoProvenance);

    let statuses = [("x-aaaa".to_string(), "done".to_string())]
        .into_iter()
        .collect();
    let done = NodeRoute {
        node: Some("x-aaaa".into()),
        source: Some(NodeSource::Name),
        ..Default::default()
    };
    assert_eq!(
        done.work_state(&statuses),
        WorkState::AllDone {
            nodes: vec!["x-aaaa".into()]
        }
    );
    let open = NodeRoute {
        node: Some("x-bbbb".into()),
        source: Some(NodeSource::Name),
        ..Default::default()
    };
    assert!(matches!(open.work_state(&statuses), WorkState::Open { .. }));
}

// work_state maps the stored status, failing OPEN on a missing node.

// A missing or unreadable transcript answers nothing and is not an error.

// The newest naming line wins over the older line near the head.

// A naming line longer than one chunk spans the backward walk's
// internal boundaries. The carried fragment must reassemble with the
// next chunk's head, or the newest answer is lost to the older line
// below it.

// The cap is the valve for a transcript that names nothing: the walk
// stops at the bound instead of reading the whole file.

fn transcript_file(dir: &std::path::Path, lines: &[&str]) -> Vec<PathBuf> {
    let path = dir.join("t.jsonl");
    std::fs::write(&path, lines.join("\n")).expect("write transcript");
    vec![path]
}

// AC-HP: a later real user turn naming a DIFFERENT node that is itself
// done carries no retask risk, so it is dropped, never contested - the
// launch prompt's done verdict stands.
#[test]
fn a_different_but_also_done_mention_is_dropped() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = transcript_file(
        dir.path(),
        &[
            r#"{"type":"user","message":{"content":"work on x-42bd please"}}"#,
            r#"{"type":"user","message":{"content":[{"type":"text","text":"also closed out x-cf20"}]}}"#,
        ],
    );
    let g = graph(&[("x-42bd", "done"), ("x-cf20", "done")]);
    let e = entry("codex-turnend-probe", None);
    let route = resolve(&e, "sid-none", &g, Some(&paths));
    assert_eq!(route.node.as_deref(), Some("x-42bd"));
    assert_eq!(route.source, Some(NodeSource::TranscriptFirst));
    assert_eq!(route.conflict, None);
    assert!(route.agreeing.is_empty());
    assert_eq!(
        route.work_state(&g.statuses),
        WorkState::AllDone {
            nodes: vec!["x-42bd".into()]
        }
    );
}

// The operator's wrong-retirement path: the launch prompt names a done
// node, a later real user turn (typed text or peer mail) retasks it onto
// an open one, and the tail goes quiet. The newest real-user-turn witness
// answers from the retask, so it conflicts with the launch node and holds
// instead of retiring on the head.
#[test]
fn a_retask_from_a_real_user_turn_keeps_the_row() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = transcript_file(
        dir.path(),
        &[
            r#"{"type":"user","message":{"content":"work on x-42bd please"}}"#,
            r#"{"type":"user","message":{"content":[{"type":"text","text":"actually, switch to x-cf20 instead"}]}}"#,
            r#"{"type":"assistant","message":{"content":"ok, working on it now"}}"#,
        ],
    );
    let g = graph(&[("x-42bd", "done"), ("x-cf20", "ready")]);
    let e = entry("codex-turnend-probe", None);
    let route = resolve(&e, "sid-none", &g, Some(&paths));
    assert_eq!(route.node.as_deref(), Some("x-42bd"));
    assert_eq!(
        route.conflict,
        Some((NodeSource::TranscriptLast, "x-cf20".to_string()))
    );
}

// A retask typed as a slash command arrives wrapped in '<command-args>',
// which starts with '<' - the unsafe direction must still count it whole.
#[test]
fn a_command_args_retask_keeps_the_row() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = transcript_file(
        dir.path(),
        &[
            r#"{"type":"user","message":{"content":"work on x-42bd please"}}"#,
            r#"{"type":"user","message":{"content":"<command-message>fno:target</command-message>\n<command-name>/fno:target</command-name>\n<command-args>\nx-cf20\n</command-args>"}}"#,
        ],
    );
    let g = graph(&[("x-42bd", "done"), ("x-cf20", "ready")]);
    let e = entry("codex-turnend-probe", None);
    let route = resolve(&e, "sid-none", &g, Some(&paths));
    assert_eq!(route.node.as_deref(), Some("x-42bd"));
    assert_eq!(
        route.conflict,
        Some((NodeSource::TranscriptLast, "x-cf20".to_string()))
    );
}

// A retask delivered as mail can arrive wrapped in '<pasted_content>', and
// a long one would be cut before the node id under turn_text's own cap.
#[test]
fn a_pasted_content_mail_retask_keeps_the_row() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = transcript_file(
        dir.path(),
        &[
            r#"{"type":"user","message":{"content":"work on x-42bd please"}}"#,
            r#"{"type":"user","message":{"content":"<pasted_content id=\"p1\">mail from lead: switch to x-cf20 instead</pasted_content>"}}"#,
        ],
    );
    let g = graph(&[("x-42bd", "done"), ("x-cf20", "ready")]);
    let e = entry("codex-turnend-probe", None);
    let route = resolve(&e, "sid-none", &g, Some(&paths));
    assert_eq!(route.node.as_deref(), Some("x-42bd"));
    assert_eq!(
        route.conflict,
        Some((NodeSource::TranscriptLast, "x-cf20".to_string()))
    );
}

// A tool result rides the harness's own "user" role too, exactly like a
// real user turn; it must not be read as a person retasking the session.
#[test]
fn a_tool_result_is_not_a_real_user_turn() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = transcript_file(
        dir.path(),
        &[
            r#"{"type":"user","message":{"content":"work on x-42bd please"}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"x-cf20 appears in this output"}]}}"#,
        ],
    );
    let g = graph(&[("x-42bd", "done"), ("x-cf20", "ready")]);
    let e = entry("codex-turnend-probe", None);
    let route = resolve(&e, "sid-none", &g, Some(&paths));
    assert_eq!(route.node.as_deref(), Some("x-42bd"));
    assert_eq!(route.conflict, None);
}

// AC-EDGE: no launch-prompt node at all, and the only mention is assistant
// text, never a real user turn - too weak to stand in on its own, so no
// node resolves rather than reading open work on a session that never
// carried it.
#[test]
fn an_assistant_only_mention_with_no_launch_node_resolves_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = transcript_file(
        dir.path(),
        &[
            r#"{"type":"user","message":{"content":"smoke test, read-only"}}"#,
            r#"{"type":"assistant","message":{"content":"checked x-2d51 in passing"}}"#,
        ],
    );
    let g = graph(&[("x-2d51", "deferred")]);
    let e = entry("codex-turnend-probe", None);
    let route = resolve(&e, "sid-none", &g, Some(&paths));
    assert_eq!(route.node, None);
    assert_eq!(route.source, None);
    assert_eq!(route.work_state(&g.statuses), WorkState::NoProvenance);
}

// AC-HP: with no launch-prompt node, a real user turn (typed text or peer
// mail) is real information, not a stray mention - it alone names the
// node. Called directly: through `resolve()` a type=="user" turn visible
// to TranscriptLast is also visible to TranscriptFirst's own forward
// scan, so this pins the sub-contract transcript_first cannot shadow.
#[test]
fn transcript_last_alone_names_the_newest_real_turn() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = transcript_file(
        dir.path(),
        &[
            r#"{"type":"assistant","message":{"content":"not a node"}}"#,
            r#"{"type":"user","message":{"content":[{"type":"text","text":"mailed over: pick up x-2d51"}]}}"#,
        ],
    );
    let ids: HashSet<String> = ["x-2d51".to_string()].into_iter().collect();
    assert_eq!(
        transcript_last(Some(&paths), &ids),
        Some("x-2d51".to_string())
    );
}

// AC-HP: a later real user turn naming the SAME node still corroborates.
#[test]
fn a_passing_mention_of_the_same_node_corroborates() {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = transcript_file(
        dir.path(),
        &[
            r#"{"type":"user","message":{"content":"work on x-42bd please"}}"#,
            r#"{"type":"user","message":{"content":[{"type":"text","text":"finished x-42bd"}]}}"#,
        ],
    );
    let g = graph(&[("x-42bd", "done")]);
    let e = entry("codex-turnend-probe", None);
    let route = resolve(&e, "sid-none", &g, Some(&paths));
    assert_eq!(route.node.as_deref(), Some("x-42bd"));
    assert_eq!(route.source, Some(NodeSource::TranscriptFirst));
    assert_eq!(route.agreeing, vec![NodeSource::TranscriptLast]);
}
