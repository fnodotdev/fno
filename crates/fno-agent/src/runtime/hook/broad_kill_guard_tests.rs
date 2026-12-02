use super::*;

#[test]
fn nudges_each_broad_kill_form() {
    for cmd in [
        "pkill -f cargo",
        "pkill cargo",
        "pkill -TERM -f 'cargo build'",
        "pkill -9f pattern",
        "pkill --full cargo",
        "/usr/bin/pkill -f cargo",
        "sudo pkill -f cargo",
        "sudo -u me killall node",
        "killall node",
        "killall -9 node",
        "killall -TERM node",
        "pkill -f x | cat",
        "pkill -f -- -x",
        "pkill -- --fast",
        "cat list | killall node",
        "echo hi\npkill cargo",
        "bash -c 'pkill -f cargo'",
        "bash -lc 'killall node'",
        "FOO=1 pkill -f x",
        "timeout 300 pkill -f x",
        "caffeinate -t 3600 pkill -f x",
        "nohup pkill cargo &",
    ] {
        assert!(decide(cmd).is_some(), "should nudge: {cmd:?}");
    }
}

#[test]
fn allows_scoped_and_unrelated_commands() {
    for cmd in [
        "kill 1234",
        "kill -- -1234",
        "kill -9 1234",
        "kill %1",
        "pkill -l",
        "pkill --help",
        "killall -l",
        "pkill",
        "killall",
        "grep pkill file.txt",
        "echo pkill cargo",
        "rg -n 'pkill -f' crates/",
        "echo 'unterminated pkill -f",
        "case $x in y) echo pick;; esac",
        "cat notes.md | head -20",
    ] {
        assert!(decide(cmd).is_none(), "should allow: {cmd:?}");
    }
}

#[test]
fn other_tools_and_blank_input_allow() {
    assert!(judge(&Value::Null).is_none());
    assert!(judge(&serde_json::json!({
        "tool_name": "Read",
        "tool_input": {"command": "pkill -f cargo"}
    }))
    .is_none());
    assert!(judge(&serde_json::json!({
        "tool_name": "Bash",
        "tool_input": {"command": "  "}
    }))
    .is_none());
}
