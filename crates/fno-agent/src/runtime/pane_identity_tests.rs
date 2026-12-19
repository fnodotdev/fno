use super::*;

fn pane(pane_id: u64, fno_id: Option<&str>, child_pid: Option<u64>, pristine: bool) -> Value {
    json!({
        "pane_id": pane_id,
        "fno_id": fno_id,
        "fno_id_state": if fno_id.is_some() { "resolved" } else { "unresolved:spawned-name" },
        "child_pid": child_pid,
        "pristine_idle_shell": pristine,
    })
}

fn row(name: &str, pane_id: u64, sid: &str) -> Value {
    json!({"name": name, "mux": {"session": "main", "pane_id": pane_id}, "harness_session_id": sid})
}

const SIGNED: &str = "codex --model gpt --dangerously-bypass-approvals-and-sandbox";

#[test]
fn direction_two_flags_signed_argv_with_no_row() {
    let out = crosscheck(&[pane(9, None, Some(11258), false)], &[], "main", &|_| {
        Some(SIGNED.to_string())
    });
    assert_eq!(
        out["pane_mismatches"],
        json!([{"pane": 9, "pid": 11258, "reason": "fno spawn signature in argv, no registry row"}])
    );
}

#[test]
fn direction_two_spares_referenced_plain_pristine_and_resolved_panes() {
    let panes = [
        pane(1, None, Some(101), false),
        pane(2, None, Some(102), false),
        pane(3, None, Some(103), true),
        pane(4, None, None, false),
        pane(
            5,
            Some("119e3c52-a4b3-4f7e-8a1c-2d3e4f5a6b7c"),
            Some(105),
            false,
        ),
    ];
    let argv = |pid: u64| match pid {
        102 => Some("/bin/zsh".to_string()),
        _ => Some(SIGNED.to_string()),
    };
    let out = crosscheck(&panes, &[row("held", 1, "x")], "main", &argv);
    assert_eq!(out["pane_mismatches"], json!([]));
}

#[test]
fn the_process_tree_walks_transitive_descendants() {
    let tree = process_tree_from(
            "    1  100 /bin/zsh\n  100  101 /bin/sh -c launcher\n  101  102 codex --dangerously-bypass-approvals-and-sandbox\n",
        );
    assert!(
        tree[&100].contains("--dangerously-bypass-approvals-and-sandbox")
            && tree[&100].contains("codex")
    );
    assert!(tree[&102].starts_with("codex"));
}
