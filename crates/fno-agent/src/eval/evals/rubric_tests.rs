use super::*;

#[test]
fn parse_reply_reads_the_last_verdict_line_and_faults_garbage() {
    assert!(parse_reply("reasoning\nVERDICT: pass").unwrap());
    assert!(!parse_reply("VERDICT: pass\nVERDICT: fail").unwrap());
    assert!(parse_reply("looks fine to me").is_err());
    assert!(parse_reply("VERDICT: unknown").is_err());
}

#[test]
fn kappa_reads_perfect_and_worse_than_chance_and_refuses_degenerate() {
    let n = 10;
    let same: Vec<(bool, bool)> = (0..n).map(|i| (i % 2 == 0, i % 2 == 0)).collect();
    let k_same = kappa(&same).unwrap();
    assert!((k_same - 1.0).abs() < 1e-9);
    let flipped: Vec<(bool, bool)> = (0..n).map(|i| (i % 2 == 0, i % 2 == 1)).collect();
    assert!(kappa(&flipped).unwrap() < 0.0);
    let all_pass: Vec<(bool, bool)> = vec![(true, true); n];
    assert!(
        kappa(&all_pass).is_none(),
        "degenerate agreement is undefined"
    );
}

#[test]
fn tally_lanes_splits_rows_by_lane_and_the_vendor_refusal_fires() {
    let rows = vec![
        ("a".to_string(), true, true),
        ("a".to_string(), true, false),
        ("b".to_string(), false, false),
    ];
    let tallies = tally_lanes(&rows);
    assert_eq!(tallies.len(), 2);
    let a = tallies.iter().find(|t| t.lane == "a").unwrap();
    assert_eq!((a.n, a.agreed), (2, 1));
    let lane = LaneRow {
        name: "x".into(),
        harness: "claude".into(),
        route: "zai/glm".into(),
        account: String::new(),
        model: "glm".into(),
        effort: String::new(),
    };
    assert_eq!(vendor(&lane), "zai");
    let plain = LaneRow {
        name: "plain".into(),
        harness: "claude".into(),
        route: String::new(),
        account: String::new(),
        model: "m".into(),
        effort: String::new(),
    };
    assert_eq!(vendor(&plain), "claude");
    let codex = LaneRow {
        name: "luna".into(),
        harness: "codex".into(),
        route: "gpt-6-luna".into(),
        account: String::new(),
        model: "gpt-6-luna".into(),
        effort: String::new(),
    };
    assert_eq!(vendor(&codex), "codex");
}
