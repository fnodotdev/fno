use super::*;
use std::cell::RefCell;

const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

#[test]
fn release_record_pin_join_contract() {
    let dir = tempfile::TempDir::new().unwrap();
    let git = |base: &str, sha: &str| {
        assert_eq!(base, "v0.4.0");
        let mut subjects = vec![
            "Merge pull request #10 from o/feature/x".to_string(),
            "fix(setup): keep the shim (#11)".to_string(),
            "chore: no pr here".to_string(),
        ];
        if sha == B {
            subjects.push("feat: late work (#12)".to_string());
        }
        Ok::<_, String>(subjects)
    };
    let repinned = RefCell::new(Vec::new());
    let repin = |sha: &str, _repo: &str| {
        repinned.borrow_mut().push(sha.to_string());
        Ok::<Option<String>, String>(None)
    };
    let op = |op: &str, payload: Value| -> Value {
        serde_json::from_str(&run_in(dir.path(), op, &payload, &git, &repin)).unwrap()
    };

    assert_eq!(
        op(
            "release-pin",
            json!({"release": "v0.4.1rc1", "sha": A, "by": "lead", "repo": "o/r"})
        )["detail"],
        "the first pin needs --base-tag"
    );
    let dash = json!({"release": "v0.4.1rc1", "base_tag": "--output=x", "sha": A,
                          "by": "lead", "repo": "o/r"});
    assert_eq!(op("release-pin", dash)["exit_code"], 2);
    let first = json!({"release": "v0.4.1rc1", "base_tag": "v0.4.0", "sha": A, "by": "lead", "repo": "o/r"});
    assert_eq!(op("release-pin", first)["included"], json!([10, 11]));

    // AC2: a joiner already in the pin is refused and named.
    let refused = op(
        "release-join",
        json!({"release": "v0.4.1rc1", "pr": 11, "by": "lead"}),
    );
    assert_eq!(refused["exit_code"], 3);
    assert!(
        refused["detail"].as_str().unwrap().contains("PR #11"),
        "{refused}"
    );
    let joined = op(
        "release-join",
        json!({"release": "v0.4.1rc1", "pr": 13, "by": "lead"}),
    );
    assert_eq!(joined["outcome"], "joined");

    // AC1: a moved pin appends; the history reads both pins in order.
    let moved = op(
        "release-pin",
        json!({"release": "v0.4.1rc1", "sha": B, "by": "lead", "repo": "o/r",
                                             "reason": "late fix"}),
    );
    assert_eq!(
        (moved["pins"].clone(), moved["included"].clone()),
        (json!(2), json!([10, 11, 12]))
    );
    let shown = op("release-show", json!({"release": "v0.4.1rc1"}));
    let record = &shown["record"];
    let shas: Vec<&str> = record["pins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["sha"].as_str().unwrap())
        .collect();
    assert_eq!(shas, vec![A, B]);
    assert_eq!(current_sha(record), Some(B));
    assert_eq!(record["joiners"][0]["pr"], 13);
    assert_eq!(*repinned.borrow(), vec![A.to_string(), B.to_string()]);

    let bad = op("release-show", json!({"release": "../x"}));
    assert_eq!(bad["exit_code"], 2);
}
