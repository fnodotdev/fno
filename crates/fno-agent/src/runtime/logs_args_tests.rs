use super::*;

#[test]
fn logs_rows() {
    let a = parse_logs_args(&["worker-A".to_string()]).unwrap();
    assert_eq!(a.name, "worker-A");
    assert_eq!(a.tail, 100);
    assert!(!a.follow);
    let a = parse_logs_args(&[
        "w".to_string(),
        "-n".to_string(),
        "5".to_string(),
        "-f".to_string(),
    ])
    .unwrap();
    assert_eq!(a.tail, 5);
    assert!(a.follow);
    // Attached short form `-n5` (codex P2) and the `--tail=N` equals form.
    assert_eq!(
        parse_logs_args(&["w".to_string(), "-n5".to_string()])
            .unwrap()
            .tail,
        5
    );
    assert_eq!(
        parse_logs_args(&["w".to_string(), "--tail=7".to_string()])
            .unwrap()
            .tail,
        7
    );
    let err = parse_logs_args(&["w".to_string(), "--tail".to_string(), "-3".to_string()]);
    assert!(matches!(err, Err((2, _))));

    // (codex P2, PR #431): -J must parse like --json on the
    // Rust-routed `logs` path, not fall through to "unknown flag".
    let a = parse_logs_args(&["w".to_string(), "-J".to_string()]).unwrap();
    assert!(a.json_out);

    // (codex P2, PR #431): -A/-J must parse identically to
    // --all/--json on the Rust-routed `trace` path.
    let short = parse_trace_args(&["-A".to_string(), "-J".to_string()]).unwrap();
    let long = parse_trace_args(&["--all".to_string(), "--json".to_string()]).unwrap();
    assert!(short.all_agents && short.json_out);
    assert_eq!(short.all_agents, long.all_agents);
    assert_eq!(short.json_out, long.json_out);
}
