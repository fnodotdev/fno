use super::*;
use serde_json::json;
use std::io::Write as _;

const HEAD: &str = "deadbeefdeadbeefdeadbeefdeadbeef00000001";

/// One footnote session bound to `x-aaaa` whose final `footnotes` record
/// sits at `head`, with one accepted and one rejected claim.
fn bound_at(root: &Path, head: &str) -> Vec<(String, PathBuf)> {
    let sid = "0199aaaa-0000-7000-8000-000000000001";
    let dir = root.join("proj").join(sid);
    std::fs::create_dir_all(&dir).unwrap();
    let mut f = std::fs::File::create(transcript_file(&dir, sid)).unwrap();
    let claims = json!([
        {"text": "tests pass", "verdict": "accepted",
         "footnotes": [{"source": "run:cargo test", "verdict": "accepted"}]},
        {"text": "the reader handles stale heads", "verdict": "rejected",
         "footnotes": [{"source": "diff:src/a.rs", "verdict": "rejected"},
                       {"source": "read:src/b.rs", "verdict": "accepted"}]}
    ]);
    for (ty, data) in [
        ("header", json!({"cwd": "/w", "harness": "footnote"})),
        (
            "footnotes",
            json!({"ending": "done", "head_sha": head, "claims": claims}),
        ),
    ] {
        let rec = json!({"v": 1, "ts": "2026-10-18T00:00:00.000Z", "session_id": sid,
                "type": ty, "data": data, "ignorable": ty == "footnotes"});
        writeln!(f, "{rec}").unwrap();
    }
    let row = RegistryEntry {
        harness: Some("footnote".into()),
        node: Some("x-aaaa".into()),
        ..RegistryEntry::new(
            Some(sid.into()),
            crate::state::Lineage::captured((None, None, None)),
        )
    };
    let rows = std::slice::from_ref(&row);
    assert!(records_for(rows, Some("x-0000"), None, root).is_empty());
    // The loop's own footnote session binds with no node on its row.
    assert_eq!(records_for(&[], None, Some(sid), root).len(), 1);
    records_for(rows, Some("x-aaaa"), None, root)
}

/// AC5-HP: a rejected claim at the PR head is named in the done reason
/// with its failing source, and its row disagrees with CI and review.
#[test]
fn a_rejected_claim_at_the_pr_head_is_named_in_the_done_reason() {
    let tmp = tempfile::tempdir().unwrap();
    let ev = read_evidence(&bound_at(tmp.path(), HEAD), HEAD);
    let msg = ev.on_reason("PR #1 is green and reviewed".into());
    assert!(
        msg.ends_with(
            "at deadbee (advisory): 2 claims, 1 rejected, 0 missing; \
                 rejected \"the reader handles stale heads\" (source: diff:src/a.rs)"
        ),
        "{msg}"
    );
    let row = ev.on_row(json!({"done_probes": null}));
    assert_eq!(row["footnote_evidence"]["status"], "counted");
    assert_eq!(row["footnote_evidence"]["agrees_with_ci_and_review"], false);
}

/// A half-fail at the PR head goes back to its origin node: a note and a
/// forced reopen carrying the failing source, once per session and claim.
/// A failed call retries; no origin node sends nothing.
#[test]
fn a_half_fail_reopens_its_origin_node_once_and_retries_a_failed_send() {
    let tmp = tempfile::tempdir().unwrap();
    let ev = read_evidence(&bound_at(tmp.path(), HEAD), HEAD);
    let marks = tmp.path().join("marks");
    assert_eq!(ev.send_half_fails(&marks, None, |_| panic!("no origin")), 0);
    assert_eq!(ev.send_half_fails(&marks, Some("x-aaaa"), |_| false), 0);
    let mut calls = Vec::new();
    let sent = ev.send_half_fails(&marks, Some("x-aaaa"), |argv| {
        calls.push(argv.join(" "));
        true
    });
    assert_eq!(sent, 1);
    assert!(
        calls[0].starts_with("backlog note x-aaaa Half-fail:"),
        "{calls:?}"
    );
    assert!(
        calls[1].starts_with("backlog reopen x-aaaa --reason"),
        "{calls:?}"
    );
    assert!(calls[1].ends_with("--force"), "{calls:?}");
    assert!(calls[1].contains("source: diff:src/a.rs"), "{calls:?}");
    assert_eq!(
        ev.send_half_fails(&marks, Some("x-aaaa"), |_| panic!("deduped")),
        0
    );
}
