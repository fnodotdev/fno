use super::*;

// Single-question wrappers over `tail_finding`, kept test-side: production
// code reads both questions off one parsed finding instead of two.
fn tail_done(paths: Option<&[PathBuf]>, harness: &str) -> bool {
    tail_finding(paths, harness).is_some_and(|f| f.word == "done")
}

fn waiting_on_user(paths: Option<&[PathBuf]>, harness: &str) -> bool {
    tail_finding(paths, harness).is_some_and(|f| finding_waits_on_user(&f))
}

fn transcript(tag: &str, lines: &[&str]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fno-reap-evidence-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("session.jsonl");
    std::fs::write(&path, lines.join("\n") + "\n").unwrap();
    path
}

const TARGET: &str = r#"{"type":"user","message":{"role":"user","content":"<command-message>fno:target</command-message>\n<command-name>/fno:target</command-name>\n<command-args>x-1</command-args>"}}"#;
const CHAT: &str =
    r#"{"type":"user","message":{"role":"user","content":"what if the reaper kept brainstorms?"}}"#;
const PROMISE: &str = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"<promise>MISSION COMPLETE: shipped</promise>"}]}}"#;
const PLAIN: &str = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"working on it"}]}}"#;
const QUESTION: &str = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Grant the lead role?"}]}}"#;
// A second live-fleet specimen: a turn that ends on a `<watching>` tag
// naming a person, not an async check - the shape that was lost before this
// tag joined the your-move signal as a reason to keep.
const WATCHING_PERSON: &str = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"<watching reason=\"person\" on=\"lead\">"}]}}"#;
const WATCHING_CI: &str = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"<watching reason=\"ci\" pr=\"1744\" timeout=\"15m\">"}]}}"#;
// A live-fleet specimen: plain prose that says it is waiting on the user,
// with no `?`, no y/n pattern, and no `<promise>` or `<help>` tag.
// `classify_tail` reads this as "working", same as PLAIN - the project's one
// question detector is syntactic, not lexical (see the plan's "Uncovered
// case").
const PROSE_WAIT: &str = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Waiting on you: the lead role still has to be granted. I start nothing until then."}]}}"#;

#[test]
fn the_head_names_the_skill_and_the_tail_names_the_end() {
    let done = transcript("done", &[TARGET, PLAIN, PROMISE]);
    let reopened = transcript("reopened", &[TARGET, PROMISE, CHAT]);
    let continued = transcript("continued", &[TARGET, PROMISE, PLAIN]);
    let brainstorm = transcript("brainstorm", &[CHAT, PLAIN]);
    let one = |p: &PathBuf| Some(vec![p.clone()]);

    assert_eq!(fno_skill(one(&done).as_deref()), Some(true));
    assert_eq!(fno_skill(one(&brainstorm).as_deref()), Some(false));
    assert_eq!(fno_skill(Some(&[])), None);
    assert_eq!(fno_skill(None), None);

    assert!(tail_done(one(&done).as_deref(), "claude"));
    // A user turn after the promise reopens the session.
    assert!(!tail_done(one(&reopened).as_deref(), "claude"));
    assert!(!tail_done(one(&continued).as_deref(), "claude"));
    assert!(!tail_done(one(&brainstorm).as_deref(), "claude"));
    assert!(!tail_done(one(&done).as_deref(), "opencode"));
}

#[test]
fn a_pending_question_reads_waiting_on_user_never_done() {
    let asked = transcript("asked", &[TARGET, PLAIN, QUESTION]);
    let prose_wait = transcript("prose-wait", &[TARGET, PLAIN, PROSE_WAIT]);
    let done = transcript("asked-done", &[TARGET, QUESTION, PROMISE]);
    let one = |p: &PathBuf| Some(vec![p.clone()]);

    assert!(waiting_on_user(one(&asked).as_deref(), "claude"));
    assert!(!tail_done(one(&asked).as_deref(), "claude"));

    // The specimen's own wording: free prose with no syntactic marker reads
    // as neither done nor waiting_on_user (see the plan's "Uncovered case").
    assert!(!waiting_on_user(one(&prose_wait).as_deref(), "claude"));
    assert!(!tail_done(one(&prose_wait).as_deref(), "claude"));

    // A later promise clears the earlier question from the tail.
    assert!(!waiting_on_user(one(&done).as_deref(), "claude"));
    assert!(tail_done(one(&done).as_deref(), "claude"));

    assert!(!waiting_on_user(Some(&[]), "claude"));
    assert!(!waiting_on_user(None, "claude"));
}

#[test]
fn a_watching_tag_waits_on_user_only_when_its_reason_is_a_person() {
    let waits_on_lead = transcript("watching-person", &[TARGET, PLAIN, WATCHING_PERSON]);
    let watches_ci = transcript("watching-ci", &[TARGET, PLAIN, WATCHING_CI]);
    let one = |p: &PathBuf| Some(vec![p.clone()]);

    assert!(waiting_on_user(one(&waits_on_lead).as_deref(), "claude"));
    assert!(!tail_done(one(&waits_on_lead).as_deref(), "claude"));

    // An async-check watcher (ci/review/merge_slot/outside_hold) re-invokes
    // the row on its own; it is not a wait on a person.
    assert!(!waiting_on_user(one(&watches_ci).as_deref(), "claude"));
}
