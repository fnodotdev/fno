use super::*;
use serde_json::json;

fn denied(cmd: &str) {
    assert!(decide(cmd).is_some(), "should have refused: {cmd:?}");
}

fn allowed(cmd: &str) {
    assert!(decide(cmd).is_none(), "should have allowed: {cmd:?}");
}

#[test]
fn refuses_each_unbounded_shape() {
    for cmd in [
        "cat > f.txt <<'EOF'\nhello\nEOF\nyes > /dev/null",
        "echo 'a << b'\nyes > /dev/null",
        "while true; do echo break; done",
        "cd /tmp || exit 1; while true; do sleep 60; done &",
        "timeout 1 true | yes > /dev/null",
        "yes > /dev/null  # no timeout needed",
        "yes -t 5 > /dev/null",
        "cat < /dev/zero",
        "cat 0< /dev/zero",
        "case $x in a) yes > /dev/null;; esac",
        "while true; do sleep 60; done; exit 0",
        "for ((i=0;;)); do sleep 1; done",
        "for f in *; do [ -e $f ] && break; done; while true; do sleep 60; done &",
        "/usr/bin/time -o /tmp/t.log yes > /dev/null",
        "sudo -E yes > /dev/null",
        "# handle the drained case\n: | yes > /dev/null",
        "( for ((;;)); do :; done ) &",
        "( for f in a b; do break; done ); for ((;;)); do :; done &",
        "for i in $(seq 1 24); do yes > /dev/null & done",
        "true | for ((;;)); do :; done",
        "x=$(for f in a b; do break; done); for ((;;)); do :; done",
        "case $x in a|for) echo hi;; esac; for ((;;)); do :; done",
        "case \"$m\" in a) true | for f in 1 2; do echo $f; done;; esac; for ((;;)); do :; done",
        "until false; do timeout 300 yes; done",
        "until false; do echo hi; done",
        "while true; do sleep 1; done",
        "bash -lc 'yes > /dev/null'",
        "sh -ec 'while true; do sleep 1; done'",
        "yes 2> /tmp/gtimeout",
        "yes > /tmp/timeout",
    ] {
        denied(cmd);
    }
}

#[test]
fn allows_bounded_and_ordinary_commands() {
    for cmd in [
            "timeout 300 bash -c 'exec -a fno-load-x1 yes > /dev/null'",
            "nohup bash -c 'source \"$1/eval-sweep-throttle.sh\" || exit 0; _eval_sweep_run_stages \"$2\" \"$3\" \"$4\"' _ a b c d >/dev/null 2>&1 &",
            "git commit -m \"fix\nyes it works\"",
            "printf x\ntimeout 5 yes",
            "ls  # yes > /dev/null",
            "while true; do sleep 5; if gh pr checks; then break; fi; done",
            "cat > poll.sh <<'EOF'\nwhile true; do :; done\nEOF",
            "command -v yes",
            "yes |& head -c 1M",
            "while false; do echo hi; done",
            "wc -l < report.txt",
            "for ((i=0;i<10;i++)); do sleep 1; done",
            "echo \"for ((;;))\"",
            "for f in \"for ((;;))\"; do echo \"$f\"; done",
            "case $a in y|yes) echo go;; esac",
            "while true; do for n in 1 2; do echo $n; done; gh pr view && break; sleep 30; done",
            "stress --timeout 60",
            "stress --timeout=60 --cpu 1",
            "# handle the drained case\nyes | head -c 1M",
            "case $a in # y|yes esac\n y|yes) echo go;; esac",
            "echo hi | grep for",
            "x=$(date); for f in a b; do echo $f; done",
            "case $x in a|for) echo hi;; esac",
            "cmd --opt=value; for f in a b; do echo $f; done",
            "case \"$m\" in a) true | for f in 1 2; do echo $f; done;; esac",
            "timeout 5 bash -lc 'yes > /dev/null'",
            "timeout 300 yes > /dev/null",
            "head -c 1M /dev/zero > /dev/null",
            "echo \"oops\nyes > /dev/null &",
        ] {
            allowed(cmd);
        }
}

#[test]
fn every_advertised_remedy_actually_works() {
    let reason = decide("yes > /dev/null &").expect("refused");
    for (phrase, remedy) in [
        ("loadgen.sh", "bash scripts/lib/loadgen.sh start x1 300 8"),
        ("timeout", "timeout 300 yes > /dev/null"),
        ("gtimeout", "gtimeout 300 yes > /dev/null"),
        ("count=", "dd if=/dev/zero of=/dev/null count=10"),
        ("ulimit -t", "ulimit -t 60; yes > /dev/null"),
        ("-t <seconds>", "stress -c 8 -t 60"),
        ("yes | head -c 1M", "yes | head -c 1M"),
    ] {
        assert!(reason.contains(phrase), "no longer advertised: {phrase}");
        allowed(remedy);
    }
}

fn bash(command: &str, background: bool) -> Value {
    json!({"tool_name": "Bash", "tool_input": {"command": command, "run_in_background": background}})
}

#[test]
fn other_tools_and_blank_input_allow() {
    assert!(judge(&Value::Null).is_none());
    assert!(judge(&json!({"tool_name": "Read", "tool_input": {"command": "yes"}})).is_none());
    assert!(judge(&bash("   ", true)).is_none());
}

#[test]
fn lexer_matches_shlex_punctuation_shapes() {
    let toks = shlex_tokens("x=$(echo 1); yes").expect("lexes");
    assert_eq!(toks, ["x=$", "(", "echo", "1", ");", "yes"]);
    let toks = shlex_tokens("for ((i=0;;)); do :").expect("lexes");
    assert_eq!(toks, ["for", "((", "i=0", ";;));", "do", ":"]);
    assert_eq!(shlex_tokens("a '' b").expect("lexes"), ["a", "", "b"]);
    assert_eq!(shlex_tokens("\"a\\$b\\\"c\"").expect("lexes"), ["a\\$b\"c"]);
    assert!(shlex_tokens("echo \"open").is_none());
    assert!(shlex_tokens("echo trailing\\").is_none());
}
