use super::*;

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
